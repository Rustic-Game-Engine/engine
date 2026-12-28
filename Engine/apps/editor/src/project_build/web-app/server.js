import express from "express";
import { join } from "node:path";

const app = express();
app.use(express.static(join(import.meta.dirname, "public")));
const port = Number(process.env.PORT || 3000);
app.listen(port, () => console.log(`Game running at http://localhost:${port}`));
