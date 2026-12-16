with big as (select user_id, amount from payments where amount > 1) select u.id, (select sum(amount) as total from big where user_id = u.id for json path, without_array_wrapper) as doc from users u
