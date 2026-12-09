// Same owning queue. Base comparison only, not the game's soft/contact filter.
struct Case { p:vec4<f32>, n:vec4<f32>, expected:vec4<f32> }
struct Packet { custom:vec4<f32>, bias:vec4<f32>, meta:vec4<u32>, scales:vec4<f32>, cases:array<Case,6> }
@group(0) @binding(0) var spot_map:texture_depth_2d_array;
@group(0) @binding(1) var<storage,read_write> result:array<u32,2>;
@group(0) @binding(2) var<storage,read> packet:Packet;
@group(0) @binding(3) var comparison:sampler_comparison;
@group(0) @binding(4) var cube_map:texture_depth_cube_array;
fn write_status(ok:bool){
    result[0]=select(0u,0x504c4154u,ok);result[1]=select(0u,0x53484457u,ok);
}
fn weight()->f32{
    let bits=(packet.meta.x>>24u)&255u;
    return select(f32(255u-bits)/200.0,1.0,bits==0u);
}
fn visibility_ok(lo:f32,v:f32,hi:f32)->bool{
    let w=weight();let weighted=1.0-w*(1.0-v);let expected=(1.0-packet.scales.y)+packet.scales.y*v;
    return lo>=0.0&&hi<=1.0&&lo<=v+0.002&&v<=hi+0.002&&abs(w-packet.scales.y)<=0.0001&&abs(weighted-expected)<=0.0001&&abs(max(weighted,0.0)-max(expected,0.0))<=0.0001;
}
fn major(v:vec3<f32>)->f32{let a=abs(v);return max(a.x,max(a.y,a.z));}
@compute @workgroup_size(1)
fn verify_point(){
    let slot=packet.meta.y;let size=textureDimensions(cube_map,0).x;
    if packet.meta.z!=0u||packet.meta.w!=6u||slot>=textureNumLayers(cube_map)||size==0u{write_status(false);return;}
    let encoded=(packet.meta.x>>16u)&255u;
    let far=encoded>128u;
    let scale=select(1.0,packet.scales.x/f32(size),far);
    var ok=abs(scale-packet.scales.z)<=0.0001;
    for(var i=0u;i<6u;i++){
        let c=packet.cases[i];let p=c.p.xyz;
        let q=p+packet.bias.x*normalize(-p)+c.n.xyz*(packet.bias.y*scale*major(p));
        let zw=-major(q)*packet.custom.xy+packet.custom.zw;
        let depth=zw.x/zw.y;let direction=normalize(q*vec3<f32>(1.0,1.0,-1.0));
        if !(all(abs(vec4<f32>(direction,depth)-c.expected)<=vec4<f32>(0.002)))||!(depth>=0.0&&depth<=1.0){ok=false;continue;}
        let lo=textureSampleCompareLevel(cube_map,comparison,direction,i32(slot),0.0);
        let v=textureSampleCompareLevel(cube_map,comparison,direction,i32(slot),depth);
        let hi=textureSampleCompareLevel(cube_map,comparison,direction,i32(slot),1.0);
        if !visibility_ok(lo,v,hi){ok=false;}
    }
    write_status(ok);
}
fn basis(z:vec3<f32>)->mat3x3<f32>{
    let sign=select(1.0,-1.0,(bitcast<u32>(z.z)&0x80000000u)!=0u);
    let a=-1.0/(sign+z.z);let b=z.x*z.y*a;
    return mat3x3<f32>(vec3<f32>(1.0+sign*z.x*z.x*a,sign*b,-sign*z.x),vec3<f32>(b,sign+z.y*z.y*a,-z.y),z);
}
@compute @workgroup_size(1)
fn verify_spot(){
    let slot=packet.meta.y;
    if packet.meta.z!=1u||packet.meta.w!=3u||slot>=textureNumLayers(spot_map){write_status(false);return;}
    let x=packet.custom.x;let z=packet.custom.y;
    let y=sqrt(max(0.0,1.0-x*x-z*z))*select(1.0,-1.0,(packet.meta.x&2u)!=0u);
    let forward=-vec3<f32>(x,y,z);let rot=basis(forward);
    var ok=true;
    for(var i=0u;i<3u;i++){
        let c=packet.cases[i];let p=c.p.xyz;
        let q=p+packet.bias.x*normalize(-p)+c.n.xyz*(packet.bias.y*dot(forward,-p));
        let projected=q*rot;let dist=-projected.z;
        if dist<=0.0{ok=false;continue;}
        let uv=projected.xy/(packet.bias.w*dist)*vec2<f32>(0.5,-0.5)+vec2<f32>(0.5);
        let depth=packet.bias.z/dist;
        if !(all(abs(vec4<f32>(uv,depth,1.0)-c.expected)<=vec4<f32>(0.002)))||!(all(uv>=vec2<f32>(0.0))&&all(uv<=vec2<f32>(1.0))&&depth>=0.0&&depth<=1.0){ok=false;continue;}
        let lo=textureSampleCompareLevel(spot_map,comparison,uv,i32(slot),0.0);
        let v=textureSampleCompareLevel(spot_map,comparison,uv,i32(slot),depth);
        let hi=textureSampleCompareLevel(spot_map,comparison,uv,i32(slot),1.0);
        if !visibility_ok(lo,v,hi){ok=false;}
    }
    write_status(ok);
}
