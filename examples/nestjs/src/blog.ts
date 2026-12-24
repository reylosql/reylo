import {
  type ArgumentMetadata,
  BadRequestException,
  Body,
  Controller,
  Get,
  Injectable,
  NotFoundException,
  Param,
  ParseIntPipe,
  Post,
} from "@nestjs/common";
import { Pool } from "pg";
import { reylo, type Reylo } from "reylo/adapters/pg";
import createPost from "./queries/create_post.sql";
import getUser from "./queries/get_user.sql";
import listPosts from "./queries/list_posts.sql";

@Injectable()
class UserIdPipe extends ParseIntPipe {
  override async transform(value: unknown, metadata: ArgumentMetadata) {
    const id = await super.transform(value, metadata);
    // Both users.id and posts.user_id are signed Postgres integers.
    if (id == null || id < -2147483648 || id > 2147483647) throw new BadRequestException();
    return id;
  }
}

@Injectable()
export class BlogService {
  private readonly db: Reylo;

  constructor(pool: Pool) {
    this.db = reylo(pool);
  }

  user(id: number) {
    return this.db.run(getUser, { id });
  }

  posts() {
    return this.db.run(listPosts);
  }

  create(userId: number, title: string, body: string | null) {
    return this.db.try(createPost, { user_id: userId, title, body });
  }
}

@Controller()
export class BlogController {
  constructor(private readonly blog: BlogService) {}

  @Get("users/:id")
  async user(@Param("id", UserIdPipe) id: number) {
    const user = await this.blog.user(id);
    if (!user) throw new NotFoundException();
    return user;
  }

  @Get("posts")
  posts() {
    return this.blog.posts();
  }

  @Post("posts")
  async create(
    @Body("user_id", UserIdPipe) userId: number,
    @Body("title") title: unknown,
    @Body("body") body: unknown,
  ) {
    if (typeof title !== "string" || (body != null && typeof body !== "string")) {
      throw new BadRequestException();
    }
    const { value, error } = await this.blog.create(userId, title, body ?? null);
    if (error?.code === "23503" && error.constraint === "posts_user_id_fkey") {
      throw new NotFoundException();
    }
    if (error) throw error;
    return value;
  }
}
