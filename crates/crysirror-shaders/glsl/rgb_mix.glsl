// SPDX-License-Identifier: MPL-2.0
// Interpolate the three rows of an RGB transform with the source image.
varying vec2 vTextureCoord;
uniform sampler2D uSampler;
uniform vec4 rowR;
uniform vec4 rowG;
uniform vec4 rowB;
void main(){
 vec4 c=texture2D(uSampler,vTextureCoord);
 vec3 converted=vec3(dot(c.rgb,rowR.xyz),dot(c.rgb,rowG.xyz),dot(c.rgb,rowB.xyz));
 gl_FragColor=vec4(mix(c.rgb,converted,rowR.w),c.a);
}
