import { defineEndpoint } from "script-server";
import create from "./orders.create.ts";

export default defineEndpoint({ name: "schema", handler: () => create.schema });
