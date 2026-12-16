select c.t from users s, lateral (select p.title as t from posts p where p.user_id = s.id union all select z.email from users z) c
