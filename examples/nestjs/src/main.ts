import "reflect-metadata";
import { Module, type OnApplicationShutdown } from "@nestjs/common";
import { NestFactory } from "@nestjs/core";
import { Pool } from "pg";
import { BlogController, BlogService } from "./blog.js";

@Module({
  controllers: [BlogController],
  providers: [
    BlogService,
    {
      provide: Pool,
      useFactory() {
        const connectionString = process.env.DATABASE_URL;
        if (!connectionString) throw new Error("Set DATABASE_URL, in .env or in the environment");
        return new Pool({ connectionString });
      },
    },
  ],
})
class AppModule implements OnApplicationShutdown {
  constructor(private readonly pool: Pool) {}

  onApplicationShutdown() {
    return this.pool.end();
  }
}

const app = await NestFactory.create(AppModule);
app.enableShutdownHooks();
await app.listen(Number(process.env.PORT ?? 3000), "127.0.0.1");
