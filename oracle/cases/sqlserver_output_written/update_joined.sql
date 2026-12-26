update o set name = 'x' output inserted.name, inserted.note from orgs o join src s on s.id = o.id where o.note is not null
