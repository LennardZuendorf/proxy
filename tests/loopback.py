"""The HTTP server every fixture listens with."""
from http.server import ThreadingHTTPServer
from socketserver import TCPServer


class LoopbackServer(ThreadingHTTPServer):
    def server_bind(self):
        # HTTPServer resolves a hostname after bind (socket.getfqdn), which can stall for
        # tens of seconds on macOS. A fixture only needs its numeric loopback address.
        TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address
