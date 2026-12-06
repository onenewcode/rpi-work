package com.pirust.rpiwork

import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.provider.Settings
import androidx.core.content.FileProvider
import io.flutter.plugin.common.MethodChannel
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URI
import java.net.URISyntaxException
import java.security.MessageDigest
import java.util.concurrent.Executors

/** The install source is independent of the connected Work node. */
internal class AndroidUpdates(private val activity: MainActivity) {
    private data class Release(val version: String, val bytes: Long, val url: URI)

    private val latest by lazy { configuredUrl(BuildConfig.RPI_WORK_UPDATE_METADATA_URL) }
    private val releases by lazy { configuredUrl(BuildConfig.RPI_WORK_UPDATE_RELEASES_URL) }
    private val assetHosts by lazy {
        BuildConfig.RPI_WORK_ANDROID_ASSET_REDIRECT_HOSTS.split(',')
            .map { it.trim().lowercase() }.filter { it.isNotEmpty() }.toSet() + releases.host.lowercase()
    }

    private val manager = activity.packageManager
    private val preferences = activity.getSharedPreferences("android-updates", 0)
    private val directory = File(activity.cacheDir, "updates")
    private var release: Release? = null
    private var prepared: File? = null
    private var busy = false

    fun register(channel: MethodChannel) = channel.setMethodCallHandler { call, result ->
        when (call.method) {
            "settings" -> run(result) {
                mapOf(
                    "automatic" to preferences.getBoolean("automatic", false),
                    "version" to installedPackage().versionName.orEmpty(),
                    "supported" to Build.SUPPORTED_ABIS.contains("arm64-v8a"),
                )
            }
            "setAutomatic" -> {
                val enabled = call.arguments as? Boolean
                if (enabled == null) {
                    result.error("update", "无效的自动更新设置。", null)
                } else {
                    preferences.edit().putBoolean("automatic", enabled).apply()
                    result.success(null)
                }
            }
            "check" -> run(result) { check() }
            "download" -> run(result) {
                download()
                null
            }
            "install" -> run(result, complete = ::openInstaller) {
                val selected = release ?: throw UpdateError("请先检查更新。")
                val file = prepared ?: throw UpdateError("请先下载更新。")
                validatePackage(file, selected)
                file
            }
            else -> result.notImplemented()
        }
    }

    private fun <T> run(result: MethodChannel.Result, complete: (T) -> Any? = { it }, work: () -> T) {
        if (busy) {
            result.error("update", "已有更新操作正在进行。", null)
            return
        }
        busy = true
        worker.execute {
            val outcome = runCatching(work)
            activity.runOnUiThread {
                busy = false
                outcome.mapCatching(complete).fold(
                    onSuccess = result::success,
                    onFailure = { error ->
                        result.error("update", (error as? UpdateError)?.message ?: "更新失败，请检查网络或设备存储后重试。", null)
                    },
                )
            }
        }
    }

    private fun check(): Map<String, Any> {
        if (!Build.SUPPORTED_ABIS.contains("arm64-v8a")) {
            throw UpdateError("正式更新包仅支持 ARM64 设备。")
        }
        val metadata = JSONObject(readText(latest, 2 * 1024 * 1024))
        val tag = metadata.optString("tag_name")
        val version = tag.removePrefix("v")
        val rank = versionRank(version)
        if (tag == version || rank == null || metadata.optBoolean("draft") || metadata.optBoolean("prerelease")) {
            throw UpdateError("无法识别更新源上的正式版本。")
        }
        val current = versionRank(installedPackage().versionName.orEmpty())
        val assets = metadata.getJSONArray("assets")
        val published = (0 until assets.length()).map { assets.getJSONObject(it) }
            .filter { it.optString("state") == "uploaded" }
        val size = published.singleOrNull { it.optString("name") == APK }?.optLong("size") ?: 0
        val hasChecksum = published.count { it.optString("name") == "$APK.sha256" } == 1
        val candidate = if ((current == null || rank > current) && size in 1..MAX_APK && hasChecksum) {
            Release(version, size, URI("${releases.toASCIIString().trimEnd('/')}/download/v$version/$APK"))
        } else null
        if (candidate != release) prepared = null
        release = candidate
        return when {
            candidate != null -> mapOf("status" to "available", "version" to version, "ready" to (prepared?.isFile == true))
            current != null && rank <= current -> mapOf("status" to "current")
            else -> mapOf("status" to "unpublished")
        }
    }

    private fun download() {
        val selected = release ?: throw UpdateError("请先检查更新。")
        val line = readText(URI("${selected.url}.sha256"), 1024).trim()
        val expected = CHECKSUM.matchEntire(line)?.groupValues?.get(1)?.lowercase()
            ?: throw UpdateError("发布文件缺少有效的 SHA-256 校验值。")
        if (!directory.isDirectory && !directory.mkdirs()) throw IOException()
        val target = File(directory, "v${selected.version}-$APK")
        val expiry = System.currentTimeMillis() - 7L * 24 * 60 * 60 * 1000
        directory.listFiles()?.filter { it != target && it.lastModified() < expiry }?.forEach { it.delete() }
        if (target.isFile && target.length() == selected.bytes &&
            target.inputStream().use { digest(it, selected.bytes) } == expected) {
            validatePackage(target, selected)
            prepared = target
            return
        }
        prepared = null
        val partial = File.createTempFile("download-", ".apk", directory)
        try {
            val checksum = fetch(selected.url) { input ->
                partial.outputStream().use { output ->
                    digest(input, selected.bytes) { bytes, count -> output.write(bytes, 0, count) }
                }
            }
            if (partial.length() != selected.bytes || checksum != expected) {
                throw UpdateError("更新包的大小或 SHA-256 校验失败。")
            }
            validatePackage(partial, selected)
            if (!partial.renameTo(target)) throw IOException()
            prepared = target
        } finally {
            partial.delete()
        }
    }

    private fun validatePackage(file: File, selected: Release) {
        @Suppress("DEPRECATION")
        val archive = manager.getPackageArchiveInfo(file.path, signingFlags)
            ?: throw UpdateError("无法读取更新包，需重新下载。")
        val installed = installedPackage()
        if (archive.packageName != activity.packageName || archive.versionName != selected.version ||
            versionCode(archive) <= versionCode(installed)) {
            throw UpdateError("更新包与当前应用不匹配，或版本号偏低。")
        }
        val signers = signers(installed)
        if (signers.isEmpty() || signers != signers(archive)) {
            throw UpdateError("更新包签名与当前安装不一致。请使用同一签名的正式版本。")
        }
    }

    private fun openInstaller(file: File): String {
        if (activity.isFinishing || activity.isDestroyed || !activity.hasWindowFocus()) {
            throw UpdateError("请返回 WorkrPi 后重试安装。")
        }
        if (Build.VERSION.SDK_INT >= 26 && !manager.canRequestPackageInstalls()) {
            activity.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${activity.packageName}")))
            return "permission"
        }
        val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.updates", file)
        activity.startActivity(Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, "application/vnd.android.package-archive")
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        })
        return "installer"
    }

    @Suppress("DEPRECATION")
    private fun installedPackage(): PackageInfo = manager.getPackageInfo(activity.packageName, signingFlags)

    @Suppress("DEPRECATION")
    private val signingFlags: Int get() = if (Build.VERSION.SDK_INT >= 28) {
        PackageManager.GET_SIGNING_CERTIFICATES
    } else PackageManager.GET_SIGNATURES

    @Suppress("DEPRECATION")
    private fun versionCode(info: PackageInfo): Long = if (Build.VERSION.SDK_INT >= 28) {
        info.longVersionCode
    } else info.versionCode.toLong()

    @Suppress("DEPRECATION")
    private fun signers(info: PackageInfo): Set<String> = (if (Build.VERSION.SDK_INT >= 28) {
        info.signingInfo?.apkContentsSigners
    } else info.signatures).orEmpty().map { it.toCharsString() }.toSet()

    private fun readText(uri: URI, limit: Int): String = fetch(uri) { input ->
        val bytes = input.readNBytesCompat(limit + 1)
        if (bytes.size > limit) throw IOException()
        bytes.toString(Charsets.UTF_8)
    }

    private fun InputStream.readNBytesCompat(limit: Int): ByteArray {
        val output = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(8192)
        val deadline = SystemClock.elapsedRealtime() + 30_000
        while (output.size() < limit) {
            if (SystemClock.elapsedRealtime() > deadline) throw IOException()
            val count = read(buffer, 0, minOf(buffer.size, limit - output.size()))
            if (count < 0) break
            output.write(buffer, 0, count)
        }
        return output.toByteArray()
    }

    private fun digest(input: InputStream, limit: Long, write: (ByteArray, Int) -> Unit = { _, _ -> }): String {
        val sha = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(32 * 1024)
        val deadline = SystemClock.elapsedRealtime() + 5 * 60_000
        var total = 0L
        while (true) {
            if (SystemClock.elapsedRealtime() > deadline) throw IOException()
            val count = input.read(buffer)
            if (count < 0) break
            total += count
            if (total > limit) throw UpdateError("下载超出发布文件大小。")
            sha.update(buffer, 0, count)
            write(buffer, count)
        }
        return sha.digest().joinToString("") { "%02x".format(it) }
    }

    private fun configuredUrl(value: String): URI {
        val uri = try {
            URI(value)
        } catch (_: URISyntaxException) {
            throw UpdateError("更新来源配置无效。")
        }
        if (uri.scheme != "https" || uri.host == null || uri.userInfo != null ||
            uri.port !in listOf(-1, 443) || uri.rawQuery != null || uri.rawFragment != null) {
            throw UpdateError("更新来源配置无效。")
        }
        return uri
    }

    private fun <T> fetch(source: URI, read: (InputStream) -> T): T {
        val metadata = source == latest
        val hosts = if (metadata) setOf(latest.host.lowercase()) else assetHosts
        var uri = source
        repeat(5) {
            val host = uri.host?.lowercase()
            if (uri.scheme != "https" || host == null || host !in hosts ||
                uri.userInfo != null || uri.port !in listOf(-1, 443)) {
                throw UpdateError("已拒绝非官方更新地址。")
            }
            val connection = (uri.toURL().openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = false
                connectTimeout = 12_000
                readTimeout = 20_000
                setRequestProperty("User-Agent", "RPI-Work-Android-Updater")
                if (metadata) setRequestProperty("Accept", "application/vnd.github+json")
            }
            try {
                when (connection.responseCode) {
                    200 -> return connection.inputStream.use(read)
                    301, 302, 303, 307, 308 -> {
                        if (metadata) throw IOException()
                        uri = uri.resolve(connection.getHeaderField("Location") ?: throw IOException())
                    }
                    else -> throw IOException()
                }
            } finally {
                connection.disconnect()
            }
        }
        throw IOException()
    }

    private class UpdateError(message: String) : IOException(message)

    private companion object {
        val worker = Executors.newSingleThreadExecutor { task -> Thread(task, "rpi-work-update") }
        const val APK = "rpi-work-android-arm64.apk"
        const val MAX_APK = 128L * 1024 * 1024
        val VERSION = Regex("(0|[1-9][0-9]{0,3})\\.(0|[1-9][0-9]?)\\.(0|[1-9][0-9]?)")
        val CHECKSUM = Regex("([a-fA-F0-9]{64})[ \\t]+\\*?${Regex.escape(APK)}")
        fun versionRank(value: String): Int? = VERSION.matchEntire(value)?.destructured?.let { (major, minor, patch) ->
            major.toInt() * 10000 + minor.toInt() * 100 + patch.toInt()
        }
    }
}
