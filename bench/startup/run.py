import subprocess,time,sys,os,resource
runs=300
def t(name,cmd):
    best=[]
    for i in range(runs):
        s=time.perf_counter(); subprocess.run(cmd,stdout=subprocess.DEVNULL); best.append(time.perf_counter()-s)
    best.sort()
    size=os.path.getsize(cmd[0]) if os.path.exists(cmd[0]) and not cmd[0].endswith(('node','python3')) else 0
    print(f"{name:16} median {best[runs//2]*1000:.2f} ms  p90 {best[int(runs*.9)]*1000:.2f} ms  file {size//1024} KiB")
for name,cmd in [("agilang-native",["/tmp/bench_h_agin"]),("agilang-c",["/tmp/bench_h_agic"]),("c (gcc -O2)",["/tmp/bench_h_c"]),("rust",["/tmp/bench_h_rs"]),("go",["/tmp/bench_h_go"]),("node",["node","hello.js"]),("python",["python3","hello.py"])]:
    t(name,cmd)
