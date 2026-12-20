select t.id from fbp_posts t where t.author_id = :a::int8 and fbp_is_open(t)
