insert into organizations values (1, 'acme', null);
insert into departments values (1, 'sales', 1, null);
insert into users values (1, 'a', 1, 1), (2, 'b', 1, 1);
update organizations set owner_id = 1;
update departments set lead_id = 1;
insert into logs values (1, 1, 'kept');
