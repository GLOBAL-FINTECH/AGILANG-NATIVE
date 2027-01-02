const http = require("http");
http.createServer((req, res) => {
  if (req.url === "/hello") {
    res.writeHead(200, { "Content-Type": "text/plain; charset=utf-8", "Content-Length": 11 });
    res.end("hello world");
  } else { res.writeHead(404, { "Content-Length": 9 }); res.end("not found"); }
}).listen(Number(process.env.PORT), "127.0.0.1");
