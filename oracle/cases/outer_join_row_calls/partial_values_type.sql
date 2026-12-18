select k.id from (values (2, 1)) p(tag) join bigkeys k on p.column2 = k.id
