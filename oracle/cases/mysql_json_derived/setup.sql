-- A document the query of a derived table, a WITH query or a view writes is what was written into it wherever
-- the statement reads that column: alone, in another document, or under a guard. A column of stored JSON stays
-- any JSON, whatever hands it on.
create table users (id int primary key, name varchar(20) not null, role enum('admin', 'member') not null, prefs json);
create table posts (id bigint primary key, user_id int not null, title varchar(20) not null, score decimal(20, 2) not null, created_at datetime not null, note varchar(20));
create view profiles as select id as user_id, json_object('name', name, 'role', role) as doc, prefs from users;
create view totals as select user_id, json_objectagg(title, score) as by_title from posts group by user_id;
create table events (id int primary key, user_id int not null, payload json not null check (json_schema_valid('{"type": "object", "properties": {"kind": {"type": "string"}}, "required": ["kind"], "additionalProperties": false}', payload)));
create algorithm = merge view labels as select id, coalesce(note, title) as label from posts;
create view twice as select id, json_object('a', id, 'a', name) as doc from users;
create view cards as select user_id, json_object('totals', by_title) as card from totals;
create view feed as select posts.id, json_object('post', posts.id, 'label', labels.label) as doc from posts left join labels on labels.id = posts.id + 1;
create view roles as select id, role from users;
create view badges as select id, json_object('role', role) as badge from roles;
create view guards as select users.id, json_object('totals', coalesce(totals.by_title, json_object())) as card from users left join totals on totals.user_id = users.id;
insert into users values (1, 'Ada', 'admin', '{"theme": "dark"}'), (2, 'Bo', 'member', null), (3, 'Cy', 'member', 'null');
insert into posts values (9007199254740993, 1, 'first', 123456789012345678.90, '2026-01-02 03:04:05', null), (2, 1, 'second', 0.10, '2026-01-03 03:04:05', 'late'), (3, 2, 'third', -1.00, '2026-01-04 03:04:05', '');
insert into events values (1, 1, '{"kind": "a"}'), (2, 9, '{"kind": "b"}');
