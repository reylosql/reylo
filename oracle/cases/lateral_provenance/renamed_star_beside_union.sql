with u as (select 1 as k union all select 2) select c.t from users s, lateral (select p.* from posts p (pid, uid, t) where p.uid = s.id) c
