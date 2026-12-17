select u.id, max(s.qty) as best from stores u left join sales s on s.store = u.id group by u.id having count(*) > 0
