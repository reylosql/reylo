merge into docs d using (select :id::int as id) s on d.id = s.id when matched then delete returning old.doc['pair'][1] as p, new.doc -> 'pair' -> 1 as q, d.doc -> 'deep' -> 0 -> 0 as dd
