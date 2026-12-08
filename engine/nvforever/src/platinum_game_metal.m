#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <stdatomic.h>
#import <stdint.h>
#import <string.h>
#import <dispatch/dispatch.h>
// Actual user-owned game mesh upload diagnostic. No renderer takeover.
@interface PGUpload : NSObject {
@public
    atomic_int status;
    id<MTLCommandQueue> queue;
    id<MTLBuffer> source,destination,readback;
    NSUInteger bytes;
}
@end
@implementation PGUpload
@end
static id<MTLDevice> Device(void){
    static id<MTLDevice> device;static dispatch_once_t once;
    dispatch_once(&once,^{device=MTLCreateSystemDefaultDevice();});return device;
}
static id<MTLCommandQueue> Queue(void){
    static id<MTLCommandQueue> queue;static dispatch_once_t once;
    dispatch_once(&once,^{queue=[Device() newCommandQueue];});return queue;
}
void *platinum_game_mesh_allocate(const uint8_t *data,size_t len,size_t *actual){
    @autoreleasepool{
        if(!data||!actual||!len||len>1024*1024)return NULL;
        id<MTLDevice> d=Device();id<MTLCommandQueue> q=Queue();if(!d||!q)return NULL;
        PGUpload *u=[PGUpload new];atomic_init(&u->status,0);u->queue=q;u->bytes=(len+3)&~(size_t)3;
        u->source=[d newBufferWithLength:u->bytes options:MTLResourceStorageModeShared];
        u->destination=[d newBufferWithLength:u->bytes options:MTLResourceStorageModePrivate];
        u->readback=[d newBufferWithLength:u->bytes options:MTLResourceStorageModeShared];
        if(!u->source||!u->destination||!u->readback)return NULL;
        NSUInteger allocated=u->source.allocatedSize+u->destination.allocatedSize+u->readback.allocatedSize;
        if(!allocated||allocated>4*1024*1024)return NULL;
        memset(u->source.contents,0,u->bytes);memcpy(u->source.contents,data,len);
        memset(u->readback.contents,0,u->bytes);*actual=allocated;
        return (__bridge_retained void *)u;
    }
}
int platinum_game_upload_start(void *handle){
    @autoreleasepool{
        PGUpload *u=(__bridge PGUpload *)handle;if(!u||atomic_load(&u->status)!=0)return 0;
        id<MTLCommandBuffer> cmd=[u->queue commandBuffer];if(!cmd)return 0;
        id<MTLBlitCommandEncoder> e=[cmd blitCommandEncoder];if(!e)return 0;
        [e copyFromBuffer:u->source sourceOffset:0 toBuffer:u->destination destinationOffset:0 size:u->bytes];
        [e copyFromBuffer:u->destination sourceOffset:0 toBuffer:u->readback destinationOffset:0 size:u->bytes];
        [e endEncoding];atomic_store(&u->status,1);
        [cmd addCompletedHandler:^(id<MTLCommandBuffer> done){
            BOOL ok=done.status==MTLCommandBufferStatusCompleted&&memcmp(u->source.contents,u->readback.contents,u->bytes)==0;
            u->source=nil;u->readback=nil;atomic_store_explicit(&u->status,ok?2:-1,memory_order_release);
        }];
        [cmd commit];return 1;
    }
}
int platinum_game_upload_status(void *handle){
    PGUpload *u=(__bridge PGUpload *)handle;return u?atomic_load_explicit(&u->status,memory_order_acquire):-1;
}
void platinum_game_upload_release(void *handle){
    @autoreleasepool{if(handle){PGUpload *u=(__bridge_transfer PGUpload *)handle;(void)u;}}
}
