#import <Foundation/Foundation.h>
NS_ASSUME_NONNULL_BEGIN
@interface PlatinumSchedulerProbe : NSObject
@property(nonatomic,readonly,getter=isRunning) BOOL running;
- (BOOL)startWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output completion:(void (^)(NSString *message))completion;
- (BOOL)startHardeningWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output completion:(void (^)(NSString *message))completion;
- (BOOL)startMemoryWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output completion:(void (^)(NSString *message))completion;
- (BOOL)startSceneWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output completion:(void (^)(NSString *message))completion;
- (void)noteMemoryWarning;
- (void)cancel;
@end
NS_ASSUME_NONNULL_END
