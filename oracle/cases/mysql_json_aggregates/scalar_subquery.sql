select u.id, (select json_object('total', sum(s.qty)) from sales s where s.store = u.id) as o from stores u
