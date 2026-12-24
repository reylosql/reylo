select max(p.id) filter (where p.user_id = 1) as n from posts p where p.title <> ''
