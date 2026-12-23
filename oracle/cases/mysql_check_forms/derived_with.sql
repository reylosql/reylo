with posts as (select 'published' as status, null as published_at) select x.published_at from (select published_at from posts where status = 'published') x
