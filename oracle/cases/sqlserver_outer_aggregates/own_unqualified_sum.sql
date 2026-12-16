select u.id, (select sum(amount) as total from payments where user_id = u.id for json path, without_array_wrapper) as doc from users u
