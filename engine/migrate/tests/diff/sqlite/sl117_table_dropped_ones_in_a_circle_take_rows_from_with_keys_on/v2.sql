create table accounts (id integer primary key, email text);
create table posts (id integer primary key, title text);
create unique index accounts_email_key on accounts (email);
create unique index posts_title_key on posts (title);
