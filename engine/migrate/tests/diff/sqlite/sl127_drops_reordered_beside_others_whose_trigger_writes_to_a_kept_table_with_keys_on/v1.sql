create table logs (id integer primary key, comment_id integer);
create table accounts (id integer primary key, user_id integer references users(id));
create table users (id integer primary key, account_id integer references accounts(id), manager_id integer references users(id) on delete cascade);
create table comments (id integer primary key, post_id integer references posts(id), author_id integer references users(id) on delete cascade);
create table posts (id integer primary key, comment_id integer references comments(id));
create trigger comments_ad after delete on comments begin delete from logs where comment_id = old.id; end;
