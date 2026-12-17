select (select json_arrayagg(s.id) from sales s where s.store = 6 having count(u.id) > 0) as ids from stores u
