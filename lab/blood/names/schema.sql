create type option as enum ('', 'type', 'Some', 'é', 'two words', 'two_words', '2nd');
create type vec as enum ('none');
create type "日本" as enum ('はい');
create type unreadable as enum ('why');
create type "UserRole" as enum ('ADMIN', 'user');
create table "type" (id integer primary key, fn text not null, self option not null, view vec not null, "é" integer, "日本" "日本", "two words" text not null, "2nd" text, r text, map integer, seen integer, sql unreadable not null, "userRole" "UserRole" not null default 'user', roles "UserRole"[] not null default '{ADMIN,NULL}');
comment on table "type" is E'a table\r\npub fn injected() {}';
comment on column "type".fn is E'one line\nanother\rpub fn injected() {}\r\n*/ """ ${x}';
insert into "type" values (1, 'a', '', 'none', 2, 'はい', 'b c', null, 'r', 3, 4, 'why'), (2, 'b', 'two words', 'none', null, null, 'd', 'e', null, null, null, 'why');
