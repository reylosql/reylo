select /*+ merge(d) */ d.m from (select (select x.v from posts where id = 1) as m from (select if(rand() < 0.5, id, null) as v from users) x) d where d.m is not null
