select u.id, max(p.m) as m from stores u left join (select store, 1 + 1 as m from sales) p on p.store = u.id group by u.id having count(p.m) > 0
