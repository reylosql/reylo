-- loses data: accounts
-- loses data: comments
-- loses data: posts
-- loses data: users
drop trigger comments_ad;
-- a table dropped after these still references one: their keys wait for the commit
pragma defer_foreign_keys = on;
drop table comments;
drop table posts;
drop table users;
drop table accounts;
