select u.id, (select count(*) as n, max(p.created) as last from posts p where p.user_id = u.id for json path, without_array_wrapper) as doc from users u
