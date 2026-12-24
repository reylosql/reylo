select count(*) filter (where 0) as n from users intersect select count(*) filter (where 0) from posts
