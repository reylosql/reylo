-- A parameter written to or compared with an integer column is an integer of the column's width and
-- sign, so that what a row returns goes back in, in every statement that has a FROM to compare in: the
-- query that feeds an INSERT among them. MySQL's prepare calls each one a BIGINT, which a parameter
-- stays where no column and no cast says less: beside an expression, in a LIMIT, or by a bare name over a join of an
-- UPDATE.
create table counts (
  id int unsigned primary key,
  tiny tinyint not null,
  tiny_un tinyint unsigned not null,
  small smallint not null,
  small_un smallint unsigned not null,
  medium mediumint not null,
  medium_un mediumint unsigned not null,
  whole int not null,
  big bigint not null,
  big_un bigint unsigned not null,
  flag tinyint(1) not null
);
create table copies (id int unsigned primary key, big bigint not null, small smallint);
