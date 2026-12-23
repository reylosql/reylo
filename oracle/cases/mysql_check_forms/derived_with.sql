with posts as (select 'published' as status, cast(null as char(20)) as published_at) select x.published_at from (select published_at from posts where status = 'published') x
