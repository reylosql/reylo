create table accounts (id integer primary key, email text);
create table projects (id integer primary key, title text, seen_at text);
create trigger "on update of projects" after update on projects begin update projects set seen_at = null where id = new.id; end;
