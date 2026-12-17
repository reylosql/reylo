select /*+ merge(d) */ d.m from (select (select nullif(p.id, 1) from posts p order by row_number() over (order by rand()) limit 1) as m from users) d where d.m is not null
