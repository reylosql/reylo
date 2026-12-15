-- MySQL reads a whole number in a GROUP BY, inside any parentheses or behind a unary +, as the
-- select list's column at that position, and a * spreads as many columns as its FROM items have:
-- a position after one names the column the * moved there, so grouping by it leaves a row per
-- key, and the engine counts a position only before the first *. -2, 2.0 and '2' are constants.
create table positions (label varchar(10) not null, id int primary key);
