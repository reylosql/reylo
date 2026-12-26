select isnull(k, 'longer') as k from (select cast(null as varchar(3)) as k) x
