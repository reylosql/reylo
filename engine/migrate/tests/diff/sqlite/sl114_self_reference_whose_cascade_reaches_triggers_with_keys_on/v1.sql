create table comments (id integer primary key, parent_id integer references comments(id) on delete cascade, body text, score integer);
create table files (id integer primary key, comment_id integer, name text);
create virtual table comments_fts using fts5(body, content='comments', content_rowid='id');
create trigger comments_ad after delete on comments begin insert into comments_fts (comments_fts, rowid, body) values ('delete', old.id, old.body); end;
create trigger comments_files after delete on comments begin delete from files where comment_id = old.id; end;
