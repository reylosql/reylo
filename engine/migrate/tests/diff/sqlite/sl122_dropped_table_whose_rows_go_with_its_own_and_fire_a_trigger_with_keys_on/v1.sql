create table files (id integer primary key, comment_id integer, name text);
create table comments (id integer primary key, parent_id integer references comments(id) on delete cascade, body text);
create trigger comments_ad after delete on comments begin delete from files where comment_id = old.id; end;
