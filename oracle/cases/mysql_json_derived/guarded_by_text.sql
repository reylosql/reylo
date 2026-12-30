select u.id, coalesce(c.posts, '[]') as posts from users u left join (select user_id, json_arrayagg(id) as posts from posts group by user_id) c on c.user_id = u.id
