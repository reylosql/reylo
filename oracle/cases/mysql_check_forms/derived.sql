select x.published_at from (select published_at from posts where status = 'published') x
