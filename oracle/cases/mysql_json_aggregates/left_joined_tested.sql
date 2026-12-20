select json_object('name', u.name, 'total', sum(s.qty)) as o from stores u left join sales s on s.store = u.id where s.id is not null group by u.id
