select c.id, (select max(l.v) from row_text.todos(1) l) as v from crews c
