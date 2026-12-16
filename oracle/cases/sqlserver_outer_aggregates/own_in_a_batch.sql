declare @least decimal(10, 2) = 1;
select u.id, (select sum(amount) as total from payments where user_id = u.id and amount >= @least and id <> :skip for json path, without_array_wrapper) as doc from users u
