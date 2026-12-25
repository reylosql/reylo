insert into orgs (id, name, note) output inserted.name, inserted.note, inserted.qty values (:id, 'a', concat(:a, 'b'))
