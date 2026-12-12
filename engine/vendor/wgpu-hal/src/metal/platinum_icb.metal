#include <metal_stdlib>
#include <metal_command_buffer>
using namespace metal;

// Byte-exact wgpu DrawIndexedIndirectArgs / MTL indexed indirect layout.
struct IndexedArgs { uint index_count; uint instance_count; uint first_index; int base_vertex; uint first_instance; };
struct IcbArgument { command_buffer commands [[id(0)]]; };

template<typename I>
inline void translate(device const IcbArgument* icb, device const IndexedArgs* args,
                      device const I* indices, constant uint4& limits, uint tid) {
    if (tid >= limits.y) return;
    render_command cmd(icb->commands, tid);
    // Persistent slots must not retain any draw from an earlier frame.
    cmd.reset();
    IndexedArgs a = args[limits.x + tid];
    if (a.index_count == 0 || a.instance_count == 0 ||
        a.first_index > limits.z || a.index_count > limits.z - a.first_index) return;
    cmd.draw_indexed_primitives(primitive_type::triangle, a.index_count,
                                indices + a.first_index, a.instance_count,
                                a.base_vertex, a.first_instance);
}

kernel void platinum_icb_u16(device const IcbArgument* icb [[buffer(0)]],
                             device const IndexedArgs* args [[buffer(1)]],
                             device const ushort* indices [[buffer(2)]],
                             constant uint4& limits [[buffer(3)]], uint tid [[thread_position_in_grid]]) {
    translate(icb, args, indices, limits, tid);
}
kernel void platinum_icb_u32(device const IcbArgument* icb [[buffer(0)]],
                             device const IndexedArgs* args [[buffer(1)]],
                             device const uint* indices [[buffer(2)]],
                             constant uint4& limits [[buffer(3)]], uint tid [[thread_position_in_grid]]) {
    translate(icb, args, indices, limits, tid);
}
