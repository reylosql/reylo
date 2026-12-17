select u.id, max(é) as best from stores u left join (select store, 1 + 1 as É from sales) p on p.store = u.id group by u.id having count(é) > 0
