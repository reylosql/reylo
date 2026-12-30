-- Every column type the generator maps, and the first letters of `test`.
select *, left(test, :letters) as start from samples where id = :id
