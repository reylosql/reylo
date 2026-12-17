select sum(qty) as qty, json_arrayagg(id) as ids from sales where qty > 4 having count(*) >= 1
