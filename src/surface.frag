#version 330 core
in vec4 rgb;
in vec3 viewpos;
in vec3 world_pos;
in vec3 view_normal;
uniform bool smooth_normals;
uniform mat4 light_view;
uniform bool shadows;
uniform sampler2DShadow shadow_depth;
uniform vec2 normal_blend;
uniform bool project_view;
uniform mat4 camera_view;
uniform vec4 intrinsics;
uniform sampler2D camera_color;
uniform sampler2D camera_depth;
uniform bool native_hd;
uniform bool enhance_detail;
uniform sampler2D camera_uv;
uniform sampler2D camera_original;
in float depth;
uniform int mode;
uniform float clip_y;
uniform vec3 clip_up;
uniform bool gap_overlay;
uniform vec2 range;
uniform vec3 aspect;
out vec4 result;

const vec3 purple = vec3(.46,.15,.96);
const vec3 paper = vec3(.98,.965,1.);
vec3 surface_normal() {
    // Derive the face normal from the scanned geometry in scaled view space.
    vec3 scaled = viewpos * aspect;
    vec3 area = cross(dFdx(scaled), dFdy(scaled));
    float area_sq = dot(area, area);
    vec3 normal = vec3(0., 0., 1.);
    if (area_sq > 1e-20 && area_sq < 1e20) normal = area * inversesqrt(area_sq);
    if (smooth_normals) {
        float smooth_sq = dot(view_normal, view_normal);
        if (smooth_sq > 1e-12 && smooth_sq < 1e20) {
            vec3 smooth_normal = view_normal * inversesqrt(smooth_sq);
            float alignment = dot(normal, smooth_normal);
            if (alignment < 0.) smooth_normal = -smooth_normal;
            float weight = smoothstep(normal_blend.x, normal_blend.y, abs(alignment));
            normal = normalize(mix(normal, smooth_normal, weight));
        }
    }

    return normal;
}

float visibility(float cosine) {
    if (!shadows) return 1.;
    vec3 uv = (light_view * vec4(world_pos,1.)).xyz * .5 + .5;
    vec3 edge = abs(uv - .5);
    float fade = smoothstep(.44, .49, max(edge.x, max(edge.y, edge.z)));
    if (fade >= 1.) return 1.;
    float step_size = 1. / float(textureSize(shadow_depth,0).x);
    uv.z -= (.8 + 3.5 * (1. - cosine)) * step_size;
    float sum = 0.;
    for (int y = -1; y <= 1; ++y)
        for (int x = -1; x <= 1; ++x)
            sum += texture(shadow_depth, uv + vec3(vec2(x,y) * step_size * 1.35,0.));
    return mix(sum / 9., 1., fade);
}

// A broad warm key, cool skylight, and a restrained dielectric reflection.
vec3 lit_scan(vec3 color) {
    vec3 n = surface_normal();
    vec3 key = normalize(vec3(-.48,.74,.82));
    vec3 eye = vec3(0.,0.,1.);
    float incidence = max(dot(n,key),0.);
    float sun = incidence * visibility(incidence);
    vec3 ambient = mix(vec3(.30,.265,.235), vec3(.54,.60,.74), .5 + .5*n.y);
    float n_dot_h = max(dot(n,normalize(key+eye)),0.);
    float gloss = .025 * pow(n_dot_h,36.) * sun;
    vec3 radiance = pow(max(color,vec3(0.)),vec3(2.2))
        * (ambient + vec3(.86,.80,.71)*sun) + gloss;
    // Roll highlights gently into white while preserving shadow contrast.
    vec3 excess = max(radiance - .8, vec3(0.));
    radiance = min(radiance,vec3(.8)) + excess / (1. + 5. * excess);
    return pow(radiance,vec3(1./2.2));
}

vec3 studio_surface() {
    vec3 normal = surface_normal();
    const vec3 eye = vec3(0., 0., 1.);
    vec3 key = normalize(vec3(-.38, .65, .8));
    vec3 fill = normalize(vec3(.72, .15, .66));
    float diffuse = .29 + .57 * max(dot(normal, key), 0.)
                        + .13 * max(dot(normal, fill), 0.);
    float facing = clamp(dot(normal, eye), 0., 1.);
    float highlight = pow(max(dot(normal, normalize(key + eye)), 0.), 24.);
    float edge = (1. - facing) * (1. - facing);
    return clamp(paper * diffuse + vec3(.08, .075, .085) * highlight
                 + vec3(.065, .069, .085) * edge, 0., 1.);
}

// Bound the display adjustment to measured neighboring intensities.
vec3 bounded_detail(vec3 c,vec3 l,vec3 r,vec3 t,vec3 b){
    vec3 lo = min(c,min(min(l,r),min(t,b)));
    vec3 hi = max(c,max(max(l,r),max(t,b)));
    const vec3 y = vec3(.2126,.7152,.0722);
    float contrast = dot(hi-lo,y);
    float amount = .72 * smoothstep(.025,.14,contrast);
    float lift = clamp(dot(c-.25*(l+r+t+b),y)*amount,-.055,.055);
    return clamp(c+lift,lo,hi);
}
uniform sampler2DArray source_depth;
uniform sampler2DArray source_uv;
uniform sampler2DArray source_color;
uniform int source_count;
uniform mat4 source_views[8];
uniform vec4 source_k[8];

// Choose one registered view per fragment. Blending displaced letters
// across frames introduces a double edge even when positions almost match.
vec3 project_sources(vec3 fallback) {
    float best=0., confidence=0.;
    vec3 color_sum=vec3(0.);float weight_sum=0.;
    vec3 sample_at=vec3(0.);
    vec3 n=cross(dFdx(world_pos),dFdy(world_pos));
    n*=inversesqrt(max(dot(n,n),1.e-22));
    for(int i=0;i<source_count;i++){
        mat4 view=source_views[i];
        vec3 p=(view*vec4(world_pos,1.)).xyz;
        float z=-p.z;
        if(z<.15) continue;
        vec4 k=source_k[i];
        vec2 uv=(vec2(p.x,-p.y)*k.xy/z+k.zw+.5)/vec2(640.,480.);
        vec2 margin=min(uv,1.-uv);
        float border=smoothstep(.002,.034,min(margin.x,margin.y));
        if(border<=0.) continue;
        vec3 coord=vec3(uv,float(i));
        float measured=textureLod(source_depth,coord,0.).r*65.535;
        float tolerance=.009+.003*z*z;
        float valid=1.-smoothstep(.5,1.,abs(z-measured)/tolerance);
        if(valid<=0.) continue;
        float incidence=abs(dot(mat3(view)*n,normalize(p)));
        float score=border*valid*(.52+.48*incidence)*(k.x/570.)/z;
        vec2 reg=textureLod(source_uv,coord,0.).rg;
        vec2 anchor=texelFetch(source_uv,ivec3(uv*vec2(640.,480.),i),0).rg;
        if(any(lessThanEqual(anchor,vec2(0.)))) continue;
        if(distance(reg,anchor)>.003) {
            // Do not interpolate through an invalid UV or a depth edge.
            reg=anchor;
        }
        vec3 color=textureLod(source_color,vec3(reg,float(i)),0.).rgb;
        float error=length(color-fallback);
        float w=score*score/(1.+16.*error*error);
        color_sum+=w*color;
        weight_sum+=w;
        float rank=score/(1.+.155*float(i));
        confidence=max(confidence,border*valid);
        if(rank>best){best=rank;sample_at=vec3(reg,float(i));}
    }
    if(best==0.) return fallback;
    vec3 c=textureLod(source_color,sample_at,0.).rgb;
    vec2 d=1./vec2(textureSize(source_color,0).xy);
    if(enhance_detail){
        vec3 x=vec3(d.x,0.,0.),y=vec3(0.,d.y,0.);
        vec3 l=textureLod(source_color,sample_at-x,0.).rgb;
        vec3 r=textureLod(source_color,sample_at+x,0.).rgb;
        vec3 t=textureLod(source_color,sample_at-y,0.).rgb;
        vec3 b=textureLod(source_color,sample_at+y,0.).rgb;
        c=bounded_detail(c,l,r,t,b);
    }
    vec3 average=color_sum/max(.000001,weight_sum);
    vec3 dev=c-average;
    // A coherent keyframe supplies fine detail. Clamp exposure changes at seams.
    vec3 photo=average+clamp(dev,vec3(-.06),vec3(.06))*.85;
    vec3 delta=photo-fallback;
    float luma=dot(delta,vec3(.2126,.7152,.0722));
    vec3 corrected=fallback+clamp(delta-vec3(luma),vec3(-.065),vec3(.065))
        +clamp(luma,-.135,.135);
    // Keep high-contrast print from the selected image. Bound changes
    // on uniform walls where switching camera exposure shows up as noise.
    vec3 dx=vec3(3.*d.x,0.,0.),dy=vec3(0.,3.*d.y,0.);
    vec3 lx=textureLod(source_color,sample_at-dx,0.).rgb;
    vec3 rx=textureLod(source_color,sample_at+dx,0.).rgb;
    vec3 ty=textureLod(source_color,sample_at-dy,0.).rgb;
    vec3 by=textureLod(source_color,sample_at+dy,0.).rgb;
    vec3 contrast=max(c,max(max(lx,rx),max(ty,by)))-min(c,min(min(lx,rx),min(ty,by)));
    float fine=smoothstep(.095,.30,dot(contrast,vec3(.2126,.7152,.0722)));
    return mix(fallback,mix(clamp(corrected,0.,1.),c,fine),confidence);
}
vec3 detail_color(vec2 uv) {
    vec3 c = textureLod(camera_original,uv,0.).rgb;
    if(!enhance_detail) return c;
    vec2 step_uv = 1. / vec2(textureSize(camera_original,0));
    vec3 l = textureLod(camera_original,uv-vec2(step_uv.x,0.),0.).rgb;
    vec3 r = textureLod(camera_original,uv+vec2(step_uv.x,0.),0.).rgb;
    vec3 t = textureLod(camera_original,uv-vec2(0.,step_uv.y),0.).rgb;
    vec3 b = textureLod(camera_original,uv+vec2(0.,step_uv.y),0.).rgb;
    return bounded_detail(c,l,r,t,b);
}
// Project the last tracked observation only onto visible, matching geometry.
vec3 reproject(vec3 base) {
    vec3 p = (camera_view * vec4(world_pos,1.)).xyz;
    float z = -p.z;
    if(z < .1) return base;
    vec2 pixel = vec2(p.x,-p.y) * intrinsics.xy / z + intrinsics.zw;
    vec2 uv = (pixel + .5) / vec2(640.,480.);
    if(any(lessThan(uv,vec2(.002))) || any(greaterThan(uv,vec2(.998)))) return base;
    float measured = textureLod(camera_depth,uv,0.).r * 65.535;
    float tolerance = .009 + .003 * z*z;
    float weight = 1. - smoothstep(tolerance*.45,tolerance,abs(z-measured));
    vec3 color = textureLod(camera_color,uv,0.).rgb;
    if(max(max(color.r,color.g),color.b)<.015) return base;
    if(native_hd) {
        vec2 registered = textureLod(camera_uv,uv,0.).rg;
        vec2 nearest = texelFetch(camera_uv,ivec2(uv*vec2(640.,480.)),0).rg;
        // Never interpolate through an occlusion or invalid registration.
        if(all(greaterThan(nearest,vec2(0.))) && distance(registered,nearest)<.003)
            color=detail_color(registered);
    }
    return mix(base,color,.82*weight);
}
void main(){
    if(dot(world_pos,clip_up)>clip_y) discard;
    if(mode==6) { result=vec4(0.); return; }
if(gap_overlay){
result=vec4(.78,.29,1.,1.);
return;
}
    float t=clamp((depth-range.x)/(range.y-range.x),0.,1.);
    vec3 ramp=mix(paper,purple,smoothstep(0.,.54,t));
    ramp=mix(ramp,vec3(.13,.07,.23),smoothstep(.54,1.,t));
    float lum=dot(rgb.rgb,vec3(.2126,.7152,.0722));

    vec3 col=rgb.rgb;
 if((mode==0 || mode==5) && project_view) col=reproject(col);
    if((mode==0 || mode==5) && source_count>0) col=project_sources(col);
    if(mode==5) col=lit_scan(col);
    if(mode==1) col=studio_surface();
    if(mode==2) col=ramp;
    if(mode==3) col=rgb.rgb;
    if(mode==4) col=mix(vec3(.34,.35,.37),paper,.18+.6*lum);


    result=vec4(col,1.);
}
