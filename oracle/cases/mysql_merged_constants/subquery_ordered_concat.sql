select d.m from (select (select nullif(group_concat(p.id order by p.id * z.s), '1,2') from posts p) as m from (select id, if(rand() < 0.5, 1, -1) as s from users) z) d where d.m is not null
