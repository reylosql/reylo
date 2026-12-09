-- MySQL's prepare reports an expression of one ENUM, a CASE whose results are its or LAG and
-- LEAD of it, as the ENUM itself, and the same of a SET as the SET: one label, or members, of no
-- column it names. Of a binary character set, the column and the expression are bytes, at most
-- as many as the longest label, or as all the members joined.
create table users (id int primary key, role enum('admin', 'member', 'guest') not null, status enum('on', 'off'), perms set('read', 'write', 'admin') not null, bio varchar(20));
insert into users values (1, 'admin', 'on', 'read,admin', 'a'), (2, 'member', null, '', null), (3, 'guest', 'off', 'write', 'c');
create table raw (id int primary key, e enum('x', 'y') character set binary not null, s set('p', 'q') character set binary not null);
insert into raw values (1, 'x', 'p,q'), (2, 'y', ''), (3, 'x', 'q');
