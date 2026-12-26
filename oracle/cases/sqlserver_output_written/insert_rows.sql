insert into orgs (id, name) output inserted.name values (:a, 'a'), (:b, null)
