select id in (select author_id from posts) as a, count(*) from people group by rollup (id)
