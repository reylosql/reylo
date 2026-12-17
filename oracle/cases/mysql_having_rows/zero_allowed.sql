select sum(qty) as total, json_arrayagg(id) as ids from sales where id < 0 having count(*) = 0 or max(amt) > 0
