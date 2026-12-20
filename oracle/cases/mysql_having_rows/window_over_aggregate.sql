select max(sum(amt)) over () as top, json_arrayagg(id) as ids from sales having count(amt) > 0
