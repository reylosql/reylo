select count() as n, sum(total) as spent, max(placed_at) as latest from orders where user_id = {user_id:UInt64}
