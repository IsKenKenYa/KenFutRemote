-- 空值表示旧记录没有保存原始上限。
ALTER TABLE invites ADD COLUMN max_uses INTEGER
    CHECK(max_uses > 0 AND max_uses >= remaining_uses);
ALTER TABLE invites ADD COLUMN note TEXT;
