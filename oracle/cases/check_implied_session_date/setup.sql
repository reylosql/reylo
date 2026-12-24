-- A type of a user's is read as one whose literals read the same in every session, but a
-- composite over date prints its CHECK's constant in the session's DateStyle.
create type dd as (d date);
create table ev (id int primary key, v dd not null, note text, constraint ev_note check (v <> '(2024-01-02)'::dd or note is not null));
insert into ev values (1, '(2024-01-02)', 'n'), (2, '(2024-02-01)', null);
