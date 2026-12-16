select u.id, max(s.amt) as best, json_arrayagg(s.id) as ids from stores u left join sales s on s.store = u.id group by u.id having count(s.amt) > 0
