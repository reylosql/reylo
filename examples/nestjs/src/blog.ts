import {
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
import createPost from "./queries/create_post.sql";
import getUser from "./queries/get_user.sql";
import listPosts from "./queries/list_posts.sql";

@Injectable()
export class BlogService {
  constructor(private readonly pool: Pool) {}

  user(id: number) {
    return getUser.run(this.pool, { id });
  }

  posts() {
    return listPosts.run(this.pool);
  }

  create(userId: number, title: string, body: string | null) {
    return createPost.run(this.pool, { user_id: userId, title, body });
  }
}

@Controller()
export class BlogController {
  constructor(private readonly blog: BlogService) {}

  @Get("users/:id")
  async user(@Param("id", ParseIntPipe) id: number) {
    const user = await this.blog.user(id);
    if (!user) throw new NotFoundException();
    return user;
  }

  @Get("posts")
  posts() {
    return this.blog.posts();
  }

  @Post("posts")
  create(
    @Body("user_id", ParseIntPipe) userId: number,
    @Body("title") title: unknown,
    @Body("body") body: unknown,
  ) {
    if (typeof title !== "string" || (body != null && typeof body !== "string")) {
      throw new BadRequestException();
    }
    return this.blog.create(userId, title, body ?? null);
  }
}
