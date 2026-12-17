-- A structured parameter's member is typed as a column declared as it is written, where MySQL's
-- describe of the JSON_TABLE column it reads says less: a `boolean` as a TINYINT(1), which it
-- describes as a TINYINT, and an ENUM with its labels, which it describes as text.
create table tasks (id int primary key, done boolean not null default false, status enum('new', 'it''s done', 'gone') not null default 'new');
insert into tasks values (1, true, 'new'), (2, false, 'it''s done'), (3, false, 'gone');
