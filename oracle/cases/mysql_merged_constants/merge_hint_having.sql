select /*+ merge(d) */ max(d.m) as best from (select (select x.v from posts where id = 1) as m from (select if(rand() < 0.5, id, null) as v from users) x) d having count(d.m) > 0
