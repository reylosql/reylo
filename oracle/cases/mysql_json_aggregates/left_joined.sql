select json_object('name', u.name, 'total', sum(s.qty), 'last', max(s.at)) as o from stores u left join sales s on s.store = u.id group by u.id
