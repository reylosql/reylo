select max(amt) as best, json_arrayagg(id) as ids from sales having count(null) > 0
