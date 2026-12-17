select sum(amt) as total, json_arrayagg(id) as ids from sales where id < 0 having count(tax) >= 0
