select u.id, x.best from stores u join lateral (select max(s.amt) as best from sales s where s.store = u.id having count(u.id) > 0) x on true
