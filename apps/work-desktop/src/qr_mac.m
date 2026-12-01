#import <ImageIO/ImageIO.h>
#import <Vision/Vision.h>
#include <stdint.h>
#include <string.h>

size_t work_scan_qr(const uint8_t *bytes, size_t length, uint8_t *text, size_t capacity) {
    @autoreleasepool {
        NSData *data = [NSData dataWithBytesNoCopy:(void *)bytes length:length freeWhenDone:NO];
        CGImageSourceRef source = CGImageSourceCreateWithData((__bridge CFDataRef)data, NULL);
        if (source == NULL) {
            return 0;
        }
        NSDictionary *properties = CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(source, 0, NULL));
        NSUInteger width = [properties[(__bridge NSString *)kCGImagePropertyPixelWidth] unsignedIntegerValue];
        NSUInteger height = [properties[(__bridge NSString *)kCGImagePropertyPixelHeight] unsignedIntegerValue];
        CFRelease(source);
        if (width == 0 || height == 0 || width > 24000000 / height) {
            return 0;
        }
        VNDetectBarcodesRequest *request = [[VNDetectBarcodesRequest alloc] init];
        request.symbologies = @[VNBarcodeSymbologyQR];
        VNImageRequestHandler *reader = [[VNImageRequestHandler alloc] initWithData:data options:@{}];
        if (![reader performRequests:@[request] error:nil] || request.results.count != 1) {
            return 0;
        }
        NSData *payload = [request.results.firstObject.payloadStringValue dataUsingEncoding:NSUTF8StringEncoding];
        if (payload.length == 0 || payload.length > capacity) {
            return 0;
        }
        memcpy(text, payload.bytes, payload.length);
        return payload.length;
    }
}
