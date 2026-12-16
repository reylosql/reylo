select u.id, f.user_id, f.found from users u left join (select distinct user_id, 1 as found from posts) f on f.user_id = u.id where f.found is not null
