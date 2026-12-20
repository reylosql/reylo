select sum(qty) as qty, json_arrayagg(id) as ids from pending having count(*) > 0
