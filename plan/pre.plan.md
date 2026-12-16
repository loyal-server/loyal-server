Now I wanna work on a new project currently I'm calling script-server. I'm not sure if there are other libraries or similar existing, so we'll have to double check the branding. It will be a new way to deploy an app server using only JS/TS as the app code.  We will purposfully limit the flexibility of this server, so unlike node, deno, bun etc.. it will be locked down and opininated.   The overall idea is that a user can build a website only in JavaScript or typescript (compiled at build time) and it will compile into a rust "headless" server executable.  This compiled executable is the "headless" server, but the user also will have the ability to compile a client app using tauri.   This app is basically going to be a static file server + "js endpoints" routing and execution + built in admin dashboard + built in user management + built in multi-environment app database management.  I want it to be as fast as possible while also being as secure as possible, so while this concept seems simlar to node.js and bun.js, what I want to do different is:
- make a completely isolated production server environment, no file access or execution outside client app folder, so backend file tools cannot operate outside the client app root folder.  We will limit the built-in tooling to simple privacy safe set that can be tested well. Everything else the user will need to include themselves or come in future revisions.  The idea is to simplify the server to a manageable set of features that are hardend and well tested. 
- standardize relational data on sqlite.  use sqlite for client app database operations, user sessions, app configuration, and feature gate system. there will be a built in admin dashboard with UI to manage databases, see logs/metrics, manage app users, roles and permissions, and client app specific global settings.
- dev server to run a hot-reload dev server of the client project, compiling typescript on the fly
- no execution tools or access to the host server.  All execution is inside of our runtime.  
- the js endpoint parser/server will allow the client app to "register endpoints" at app startup.  This registration will be similar to setting up MCP tools, there will be definitions that allow people and agents to know excatly what every endpoint does.  these will be defined as js/ts modules, and visible in the admin dashboard.  In the admin dashbaord, each endpoint will have an interface to test it's api, and the endpoint schema should define what UI will be shown for each endpoint.
- the admin dashboard will have a minimal aesthetic, clean and easy to follow. 
- we will be able to nest servers together, so one server or dev server can be an endpoint for another server, and we can compose multiple instances into a single server instance.  Starting the root server will start the child servers, and a failure from any server during startup will abort startup.

This will be implemented in phases:
- client app flow planning - developer flow, testing flow, git flow, release flow, migration and deployment flow, production promotion flow
- js/ts compiler
- "js endpoint" module parsing + execution
- high performance and highly scalable static file server + "js endpoint server"
- example client app
- admin dashboard
- add logging managmenmt
- add app dbs, session db, and db management
- db migration management 
- CI/CD
- manual testing