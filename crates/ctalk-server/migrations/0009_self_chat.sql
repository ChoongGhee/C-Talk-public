ALTER TABLE rooms DROP CONSTRAINT rooms_check1;
ALTER TABLE rooms ADD CONSTRAINT rooms_direct_pair_check
    CHECK ((kind = 'group' AND direct_low IS NULL AND direct_high IS NULL)
        OR (kind = 'direct' AND direct_low IS NOT NULL AND direct_high IS NOT NULL AND direct_low <= direct_high));
