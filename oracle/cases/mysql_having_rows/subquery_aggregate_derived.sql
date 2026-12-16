select u.id, max(d.m) as best from stores u left join (select store, (select max(qty) from sales) as m from sales) d on d.store = u.id group by u.id having count(d.m) > 0
