select p.id, fbp_comments_json(p.id) as comments from fbp_posts p
