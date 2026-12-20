select p.title, c.body from fbp_posts p cross join lateral fbp_comments_for(p.id) c
