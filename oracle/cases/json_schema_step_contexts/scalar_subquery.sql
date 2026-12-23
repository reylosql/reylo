select (select d.doc['pair'][-1] from docs d where d.id = o.id + 1) as p, (select d.doc -> 'deep' -> 0 -> 0 ->> 'k' from docs d where d.id = o.id) as k from docs o
