// Warm streaming Zipformer worker. A connection owns the decoder and VAD state.
#include "sherpa-onnx/c-api/c-api.h"
#include "onnxruntime_c_api.h"
#include <stdio.h>
#include <signal.h>
#include <math.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

static const OrtApi *api;
static OrtSession *vad;
static OrtMemoryInfo *cpu;
static OrtValue *inputs[3];
static float samples[64+512], state[2*128];
static int64_t rate=16000;
#define ORT(call) do { OrtStatus *err=api->call; if (err) { \
    fprintf(stderr,"Sherpa VAD: %s\n",api->GetErrorMessage(err)); exit(4); } } while(0)

static void init_vad(void) {
    api=OrtGetApiBase()->GetApi(ORT_API_VERSION);
    if (!api) exit(4);
    OrtEnv *env;
    OrtSessionOptions *opt;
    ORT(CreateEnv(ORT_LOGGING_LEVEL_ERROR,"vad",&env));
    ORT(CreateSessionOptions(&opt));
    ORT(SetIntraOpNumThreads(opt,1));
    ORT(DisableCpuMemArena(opt));
    ORT(CreateSession(env,"vad.onnx",opt,&vad));
    api->ReleaseSessionOptions(opt);
    ORT(CreateCpuMemoryInfo(OrtArenaAllocator,OrtMemTypeDefault,&cpu));
    int64_t audio_dims[]={1,576}, state_dims[]={2,1,128};
    ORT(CreateTensorWithDataAsOrtValue(cpu,samples,sizeof samples,audio_dims,2,
        ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,&inputs[0]));
    ORT(CreateTensorWithDataAsOrtValue(cpu,state,sizeof state,state_dims,3,
        ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,&inputs[1]));
    ORT(CreateTensorWithDataAsOrtValue(cpu,&rate,sizeof rate,NULL,0,
        ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,&inputs[2]));
}

static float probability(void) {
    const char *in[]={"input","state","sr"}, *out[]={"output","stateN"};
    OrtValue *values[2]={0};
    ORT(Run(vad,NULL,in,(const OrtValue *const *)inputs,3,out,2,values));
    void *p;
    ORT(GetTensorMutableData(values[0],&p));
    float prob=*(float *)p;
    ORT(GetTensorMutableData(values[1],&p));
    memcpy(state,p,sizeof state);
    api->ReleaseValue(values[0]);
    api->ReleaseValue(values[1]);
    memcpy(samples,samples+512,64*sizeof(float));
    return prob;
}

static void serve(int fd, const SherpaOnnxOnlineRecognizer *rec) {
    int16_t raw[320];
    if (recv(fd,raw,sizeof raw,MSG_WAITALL)!=sizeof raw) return;
    FILE *out=fdopen(dup(fd),"w");
    if (!out) exit(5);
    memset(samples,0,sizeof samples);
    memset(state,0,sizeof state);
    int used=0, clips=0, compressed=0;
    double power=0;
    long long total=0, base=0, quiet=0;
    const SherpaOnnxOnlineStream *s=SherpaOnnxCreateOnlineStream(rec);
    if (!s) exit(6);
    char *prev=NULL;
    do {
        float y[320];
        for (int i=0;i<320;i++) {
            float v=raw[i]/4096.f;
            if (raw[i]==32767 || raw[i]==-32768) clips++;
            // Unity slope at the knee, asymptotic to full scale.
            float d=fabsf(v)-0.75f;
            if (d>0) {
                compressed++;
                v=copysignf(0.75f+d/(1+4*d),v);
            }
            samples[64+used++]=y[i]=v;
            power+=v*v;
            total++;
            if (used==512) {
                float p=probability();
                if (p>0.15f) quiet=total;
                fprintf(out,"[{\"type\":\"vad\",\"end_ms\":%lld,\"p\":%.6f,"
                    "\"power_nano\":%.0f,\"clipped\":%d,\"compressed\":%d}]\n",
                    total/16,p,power*1e9/512,clips,compressed);
                used=clips=compressed=0;
                power=0;
            }
        }
        SherpaOnnxOnlineStreamAcceptWaveform(s,16000,y,320);
        while (SherpaOnnxIsOnlineStreamReady(rec,s)) {
            SherpaOnnxDecodeOnlineStream(rec,s);
            const SherpaOnnxOnlineRecognizerResult *r=SherpaOnnxGetOnlineStreamResult(rec,s);
            if (!r || !r->json || !r->text) exit(7);
            if ((!prev && *r->text) || (prev && strcmp(prev,r->text))) {
                fprintf(out,"[{\"type\":\"sherpa\",\"base_ms\":%lld,\"result\":%s}]\n",base/16,r->json);
                free(prev);
                prev=strdup(r->text);
            }
            SherpaOnnxDestroyOnlineRecognizerResult(r);
        }
        if (fflush(out) || ferror(out)) break;
        // Bound the beam history and avoid carrying old phrases across long pauses.
        if ((total-base>=16000*12 && total-quiet>=16000*2) || total-base>=16000*45) {
            SherpaOnnxDestroyOnlineStream(s);
            s=SherpaOnnxCreateOnlineStream(rec);
            if (!s) exit(6);
            free(prev);
            prev=NULL;
            base=total;
        }
    } while (recv(fd,raw,sizeof raw,MSG_WAITALL)==sizeof raw);
    free(prev);
    SherpaOnnxDestroyOnlineStream(s);
    fclose(out);
}

int main(int argc,char **argv) {
    struct sockaddr_un addr={.sun_family=AF_UNIX};
    if (argc!=2 || strlen(argv[1])>=sizeof addr.sun_path) return 2;
    strcpy(addr.sun_path,argv[1]);
    signal(SIGPIPE,SIG_IGN);
    FILE *oom=fopen("/proc/self/oom_score_adj","w");
    if (oom) { fputs("1000",oom); fclose(oom); }
    SherpaOnnxOnlineRecognizerConfig c={0};
    c.feat_config.sample_rate=16000;
    c.feat_config.feature_dim=80;
    c.model_config.transducer.encoder="model/encoder.int8.onnx";
    c.model_config.transducer.decoder="model/decoder.onnx";
    c.model_config.transducer.joiner="model/joiner.int8.onnx";
    c.model_config.tokens="model/tokens.txt";
    c.model_config.provider="cpu";
    c.model_config.num_threads=1;
    c.decoding_method="modified_beam_search";
    c.max_active_paths=4;
    c.hotwords_buf=getenv("CAPSULA_COMMANDS");
    if (c.hotwords_buf) c.hotwords_buf_size=strlen(c.hotwords_buf);
    c.hotwords_score=2.5;
    c.model_config.modeling_unit="bpe";
    c.model_config.bpe_vocab="model/bpe.vocab";
    const SherpaOnnxOnlineRecognizer *rec=SherpaOnnxCreateOnlineRecognizer(&c);
    if (!rec) return 3;
    init_vad();
    for (;;) {
        int fd=socket(AF_UNIX,SOCK_STREAM,0);
        if (fd<0 || connect(fd,(struct sockaddr *)&addr,sizeof addr)) return 8;
        serve(fd,rec);
        close(fd);
    }
}
