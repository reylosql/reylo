select u.id, (select json_arrayagg(s.id) from sales s where s.store = u.id having count(s.id) > 0) as ids from stores u
