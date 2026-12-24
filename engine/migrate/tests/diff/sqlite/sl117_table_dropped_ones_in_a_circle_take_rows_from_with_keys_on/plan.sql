-- loses data: accounts.team_id
-- loses data: posts.team_id
-- loses data: teams
-- loses data: awards
-- loses data: prizes
-- a table this migration drops references these: their keys wait for the commit
pragma defer_foreign_keys = on;
create table new_accounts (id integer primary key, email text);
create table new_posts (id integer primary key, title text);
insert into new_accounts (id, email) select id, email from accounts;
insert into new_posts (id, title) select id, title from posts;
-- every row is copied by now, so the old tables are emptied before any is dropped
delete from awards;
delete from prizes;
delete from teams;
delete from posts;
delete from accounts;
drop table posts;
alter table new_posts rename to posts;
drop table accounts;
alter table new_accounts rename to accounts;
drop table teams;
create unique index accounts_email_key on accounts (email);
create unique index posts_title_key on posts (title);
drop table awards;
drop table prizes;
