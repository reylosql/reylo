select id in (select author_id from posts) as a, count(*) as n from people group by id with rollup
