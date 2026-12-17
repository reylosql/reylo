select u.*, json_object('total', sum(s.qty), 'paid', sum(s.amt)) as o from stores u join sales s on s.store = u.id group by u.id
