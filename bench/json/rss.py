import subprocess,sys,resource
p=subprocess.run(sys.argv[1:],capture_output=True,text=True)
r=resource.getrusage(resource.RUSAGE_CHILDREN)
print(p.stdout.strip(), "| peak_rss_mb", r.ru_maxrss//1024, p.stderr.strip()[-200:])
