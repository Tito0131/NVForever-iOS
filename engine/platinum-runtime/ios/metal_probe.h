#import <UIKit/UIKit.h>
NS_ASSUME_NONNULL_BEGIN
/// Cumulative probe's independent direct-Metal test, not a game renderer.
@interface PlatinumMetalProbe : UIViewController
@property(nonatomic,readonly) BOOL visible;
@property(nonatomic,copy,nullable) void (^onClose)(void);
- (instancetype)initWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output;
- (void)setForegroundActive:(BOOL)active;
- (void)noteMemoryWarning;
@end
NS_ASSUME_NONNULL_END
