-- The cast turns NULL into 1, so the array keeps its NULL element.
select array_remove(array[null::int8, 1::int8], null::bool::int8) as remaining
