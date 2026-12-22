-- A CHECK's date string is converted to a date when the CHECK runs, under the writing session's
-- DATEFORMAT; a WHERE with the same text under another DATEFORMAT is another date.
create table ev (id int not null primary key, d date not null, note nvarchar(10) null, check (d <> '01/02/2024' or note is not null));
create table evt (id int not null primary key, dt datetime not null, note nvarchar(10) null, check (dt <> '2024-01-02' or note is not null));
exec (N'set dateformat dmy; insert into ev values (1, ''20240102'', null); insert into evt values (1, ''20240102'', null);');
insert into ev values (2, '20240201', null);
