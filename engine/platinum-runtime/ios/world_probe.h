#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
NS_ASSUME_NONNULL_BEGIN
// Standalone native asset ABI exercise, separate from legacy gameplay.
@interface PlatinumWorldProbe : NSObject
@property(nonatomic,readonly) BOOL active;
- (instancetype)initWithDevice:(id<MTLDevice>)device queue:(id<MTLCommandQueue>)queue library:(id<MTLLibrary>)library;
- (BOOL)run:(void (^)(void))finished;
- (NSDictionary *)report;
@end
NS_ASSUME_NONNULL_END
