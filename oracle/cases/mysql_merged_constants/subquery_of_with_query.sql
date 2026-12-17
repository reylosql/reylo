with w as (select id, if(rand() < 0.5, id, null) as v from users) select /*+ merge(d) */ d.m from (select u.id, (select w.v from w where w.id = u.id) as m from users u) d where d.m is not null
