# HTTP file server from a package

`app/` is an executable that serves files over HTTP/1.0 with `@httpd`, the package in `httpd/`. The executable's grants give the run one loopback listener, one read-only directory and the clock. The package gets only what `main` passes it for each connection: the socket, a buffer, a read-only handle on `site/public`, a clock and memory. It answers only requests whose `Host` header names the granted listener.

- `app/main.wy` accepts connections and serves each in a task, cut off after two seconds.
- `app/main.grants.toml` is everything the run may reach.
- `app/main.policy` holds `@httpd` to `Allocator, Clock, Dir<Read>, Socket`, with no unchecked code, at the reviewed digest.
- `app/main.packages` takes `@httpd` from this checkout. To take it from a registry instead, remove that file and name it under `[dependencies]` in `app/witchy.toml`.
- `app/site/public/hello.txt` is served. `app/site/private.txt` is inside the grant, but not in what the package is given. `app/secret.txt` sits beside the granted directory.

```sh
grimoire review app
grimoire run app
```

`review` prints what each file can use, and what a run is granted. From a second terminal, `curl -i http://127.0.0.1:8417/hello.txt` returns HTTP 200 and `hello from witchy`. Stop the server with Ctrl-C.

## What the package cannot reach

- **A file outside its directory.** `curl --path-as-is http://127.0.0.1:8417/../private.txt` and `/../../secret.txt` get 404: the runtime refuses any path with `..` before opening anything, and follows no link out of a granted tree.
- **A name it was not granted.** A page on another site can point its own name at `127.0.0.1` and have a browser send its requests here. The browser sends that name in `Host`, and the package answers 421 unless it names the listener the run was granted.
- **The network.** The package can dial out only if `main` passes it a `Net`, which the policy, the grants and `main` would each have to allow.

A hard link to `secret.txt` placed inside `site/public` would be served. Making one needs write access to the granted directory, which the package does not have.
