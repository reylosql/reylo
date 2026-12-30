select max(id) in (select author_id from posts) as a, count(*) in (select 1::bigint) as b from people where id > 100
