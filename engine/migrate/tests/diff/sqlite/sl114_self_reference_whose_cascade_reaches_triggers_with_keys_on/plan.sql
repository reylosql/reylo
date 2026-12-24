drop trigger comments_files;
drop trigger comments_ad;
create table new_comments (id integer primary key, parent_id integer references new_comments(id) on delete cascade, body text, score text);
insert into new_comments (id, parent_id, body, score) select id, parent_id, body, score from comments;
drop table comments;
alter table new_comments rename to comments;
create trigger comments_ad after delete on comments begin insert into comments_fts (comments_fts, rowid, body) values ('delete', old.id, old.body); end;
create trigger comments_files after delete on comments begin delete from files where comment_id = old.id; end;
