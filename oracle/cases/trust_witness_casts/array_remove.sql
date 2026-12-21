-- The cast turns NULL into 1, so the array keeps its NULL element.
select array_remove(array[null::int8, 1::int8], null::bool::int8) as remaining,
       array_remove(array[null::int8, 1::int8], null::uuid::int8) as shadowed,
       array_remove(array[null::int8, 1::int8], null::int4::int8) as filtered,
       jsonb_build_object(
         'remaining', array_remove(array[null::int8, 1::int8], null::bool::int8),
         'shadowed', array_remove(array[null::int8, 1::int8], null::uuid::int8),
         'filtered', array_remove(array[null::int8, 1::int8], null::int4::int8)
       ) as doc
