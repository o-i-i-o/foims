/**
 * 可视化页的房间分类加工（纯函数，无 DOM 依赖）。
 *
 * 办公类（工位管理范围）与机房类（机柜管理范围）共享「其他」类型；
 * 筛选下拉的选择值在此展开为后端可识别的逗号分隔类型列表。
 */

/**
 * 房间类型分类。
 *
 * 办公类（工位管理范围）：办公室、大厅、前台；机房类（机柜管理范围）：
 * 机房、弱电井。"其他"无固定性质，两类筛选均包含。
 */
export const OFFICE_ROOM_TYPE_LIST = "office,lobby,reception,other";
export const DATA_CENTER_ROOM_TYPE_LIST = "data_center,telecom_closet,other";

/** 房间类别：两个分类别名 + 任意具体类型（按字面过滤） */
export type RoomCategory = "office" | "datacenter" | string;

/** 类别别名展开为后端的逗号分隔类型列表 */
export function resolveRoomTypes(category: RoomCategory): string {
  if (category === "office") {
    return OFFICE_ROOM_TYPE_LIST;
  }
  if (category === "datacenter") {
    return DATA_CENTER_ROOM_TYPE_LIST;
  }
  return category;
}
