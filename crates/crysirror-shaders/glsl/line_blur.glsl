// SPDX-License-Identifier: MPL-2.0
// Normalized nine-sample convolution along a UV-space vector.
varying vec2 vTextureCoord;
uniform sampler2D uSampler;
uniform vec4 weights;
uniform vec4 stepUv;
void main(){
 vec4 sum=texture2D(uSampler,vTextureCoord)*stepUv.z;
 for(int i=1;i<=4;i++){
  vec2 d=stepUv.xy*float(i);
  float w=i==1?weights.x:(i==2?weights.y:(i==3?weights.z:weights.w));
  sum+=w*(texture2D(uSampler,vTextureCoord+d)+texture2D(uSampler,vTextureCoord-d));
 }
 gl_FragColor=sum;
}
