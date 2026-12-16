select u.id, p.user_id, p.m from users u left join (select user_id, 1 < all (select count(*) from posts group by user_id) as m from posts) p on p.user_id = u.id where p.m is not null
