-- loses data: users.team_id
-- loses data: teams
-- loses data: orgs
-- a table this migration drops references these: their keys wait for the commit
pragma defer_foreign_keys = on;
create table new_users (id integer primary key, name text);
insert into new_users (id, name) select id, name from users;
drop table users;
drop table teams;
alter table new_users rename to users;
drop table orgs;
