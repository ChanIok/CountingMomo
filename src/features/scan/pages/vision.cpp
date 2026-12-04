#include "features/scan/pages/vision.hpp"

#include "vendor/std.hpp"

#include "core/message/message.hpp"
#include "features/scan/layout.hpp"
#include "utils/image.hpp"

namespace features::scan::pages {

namespace {

// 卡片左侧外框相对羊皮纸背景的采样带（左缘、上缘）；避开缩略图与底部暗角。
constexpr Box shell_left_outer{-5, 10, -2, 63};
constexpr Box shell_left_inner{2, 10, 5, 63};
constexpr Box shell_top_outer{12, -5, 72, -2};
constexpr Box shell_top_inner{12, 2, 72, 5};
constexpr double shell_min_contrast = 20.0;
// 6×6 左上角菱形角标搜索区（含 ±2px 容差），避开顶端固定亮点与右下物品图案。
constexpr Box corner_search_rect{5, 5, 15, 15};
constexpr double corner_max_distance = 0.028;
constexpr double corner_min_margin = 0.015;
constexpr Box hidden_search_rect{26, 21, 48, 55};
constexpr double hidden_min_score = 0.9;
constexpr double content_min_deviation = 3.0;
// 避开顶部控件与底部渐隐；中心窄带只覆盖轨道本体，避免背景稀释对比度。
constexpr std::array<Box, 3> scrollbar_presence_bands{{
    {935, 200, 937, 3500},
    {931, 200, 934, 3500},
    {938, 200, 941, 3500},
}};
constexpr double scrollbar_presence_min_contrast = 20.0;
constexpr std::array<Box, 3> scrollbar_bottom_bands{{
    {932, 3720, 937, 3776},
    {924, 3720, 929, 3776},
    {940, 3720, 945, 3776},
}};
constexpr double scrollbar_bottom_min_contrast = 25.0;
constexpr double scrollbar_bottom_min_clear_fraction = 0.9;
constexpr int max_anchor_rows = 3;
constexpr double anchor_min_score = 0.9;
constexpr double anchor_min_sample_score = 0.8;
constexpr double anchor_min_margin = 0.05;

// 计算浮点值向量的分位数
auto quantile(std::vector<float> values, double fraction) -> double {
  if (values.empty()) {
    return 0;
  }
  // 升序排序输入序列
  std::ranges::sort(values);
  // 计算插值位置
  double position = fraction * (values.size() - 1);
  auto lower_index = static_cast<std::size_t>(position);
  auto upper_index = std::min(lower_index + 1, values.size() - 1);
  return values[lower_index] +
         (values[upper_index] - values[lower_index]) * (position - lower_index);
}

// 将矩形按偏移量移动
auto shifted(Box box, int x, int y) -> Box {
  return {box[0] + x, box[1] + y, box[2] + x, box[3] + y};
}

// 计算灰度区域像素中位数，用于抑制羊皮纸底纹与局部噪点。
auto median_luma(const cv::Mat& gray, Box box) -> double {
  auto roi = gray(rect(box));
  std::vector<float> pixels;
  pixels.reserve(static_cast<std::size_t>(roi.rows) * roi.cols);
  for (int row = 0; row < roi.rows; ++row) {
    for (int column = 0; column < roi.cols; ++column) {
      pixels.push_back(roi.at<std::uint8_t>(row, column));
    }
  }
  return quantile(std::move(pixels), 0.5);
}

// 检查卡片外框相对外侧羊皮纸背景的灰度落差，用于区分真实卡片与末尾空白槽。
auto shell_edge_present(const cv::Mat& gray, int x, int y, Box outer, Box inner) -> bool {
  return median_luma(gray, shifted(outer, x, y)) - median_luma(gray, shifted(inner, x, y)) >=
         shell_min_contrast;
}

// 使用归一化平方差同时约束角标形状与绝对亮度，避免未拥有蒙层在去均值匹配下失真。
auto match_distance(const cv::Mat& search, const cv::Mat& templ) -> double {
  cv::Mat response;
  cv::matchTemplate(search, templ, response, cv::TM_SQDIFF_NORMED);
  double best = std::numeric_limits<double>::infinity();
  for (int row = 0; row < response.rows; ++row) {
    for (int column = 0; column < response.cols; ++column) {
      double value = response.at<float>(row, column);
      if (std::isfinite(value)) {
        best = std::min(best, value);
      }
    }
  }
  return best;
}

// 读取单个扫描模板并校验尺寸与灰度方差，避免资源损坏或越界。
auto load_template(const std::filesystem::path& path, Box search_rect)
    -> std::expected<cv::Mat, core::Error> {
  auto image = utils::image::load(path);
  if (!image) {
    return std::unexpected(image.error());
  }
  auto area = rect(search_rect);
  if (image->cols > area.width || image->rows > area.height) {
    return std::unexpected(core::error("error.vision.template_too_large"));
  }
  cv::Mat gray;
  cv::cvtColor(*image, gray, cv::COLOR_BGR2GRAY);
  cv::Scalar mean;
  cv::Scalar deviation;
  cv::meanStdDev(gray, mean, deviation);
  if (deviation[0] < content_min_deviation) {
    return std::unexpected(core::error("error.vision.empty_template"));
  }
  return gray;
}

// 逐行取绝对对比度，避免白色滑块与深色轨道在纵向汇总时抵消。
auto scrollbar_visible(const cv::Mat& image) -> bool {
  std::array<cv::Mat, 3> bands;
  for (int i = 0; i < 3; ++i) {
    bands[i] = image(rect(scrollbar_presence_bands[i]));
  }
  std::vector<float> contrasts;
  contrasts.reserve(bands[0].rows);
  for (int y = 0; y < bands[0].rows; ++y) {
    std::array<double, 3> means;
    for (int i = 0; i < 3; ++i) {
      auto mean = cv::mean(bands[i].row(y));
      means[i] = (mean[0] + mean[1] + mean[2]) / 3;
    }
    double contrast = std::abs(means[0] - (means[1] + means[2]) / 2);
    contrasts.push_back(static_cast<float>(contrast));
  }
  return quantile(std::move(contrasts), 0.5) >= scrollbar_presence_min_contrast;
}

}  // namespace

// 加载页面扫描所需的问号与左上角角标灰度模板
auto load_templates(const std::filesystem::path& directory)
    -> std::expected<PageTemplates, core::Error> {
  auto hidden_question = load_template(directory / "hidden_question.png", hidden_search_rect);
  if (!hidden_question) {
    return std::unexpected(hidden_question.error());
  }
  auto owned_corner = load_template(directory / "owned_corner.png", corner_search_rect);
  if (!owned_corner) {
    return std::unexpected(owned_corner.error());
  }
  auto unowned_corner = load_template(directory / "unowned_corner.png", corner_search_rect);
  if (!unowned_corner) {
    return std::unexpected(unowned_corner.error());
  }
  return PageTemplates{
      .hidden_question = std::move(*hidden_question),
      .owned_corner = std::move(*owned_corner),
      .unowned_corner = std::move(*unowned_corner),
  };
}

// 检测列表是否触底：分析滚动条底部三条采样带对比度并计算清晰度比例
auto detect_bottom(const cv::Mat& image) -> BottomResult {
  std::array<std::vector<double>, 3> regions;
  const auto& boxes = scrollbar_bottom_bands;
  // 采样底部滑块区域及左右背景线
  for (int i = 0; i < 3; ++i) {
    auto roi = image(rect(boxes[i]));
    for (int y = 0; y < roi.rows; ++y) {
      auto mean = cv::mean(roi.row(y));
      regions[i].push_back((mean[0] + mean[1] + mean[2]) / 3);
    }
  }
  std::vector<float> contrasts;
  int clear = 0;
  // 逐行统计高对比度像素行比例
  for (std::size_t y = 0; y < regions[0].size(); ++y) {
    double contrast = regions[0][y] - (regions[1][y] + regions[2][y]) / 2;
    contrasts.push_back(static_cast<float>(contrast));
    if (contrast >= scrollbar_bottom_min_contrast) {
      ++clear;
    }
  }
  double fraction = static_cast<double>(clear) / contrasts.size();
  return {fraction >= scrollbar_bottom_min_clear_fraction, fraction,
          quantile(std::move(contrasts), 0.5)};
}

// 读取单页可见卡片拥有状态：尺寸校验 → 外壳判有无 → 6×6 角标双模板或问号匹配得出 0/1 拥有值
auto read_page(const cv::Mat& image, const Layout& layout, const PageTemplates& templates,
               int phase, bool first_page, BottomResult bottom)
    -> std::expected<Page, core::Error> {
  // 严格校验捕获图像尺寸与色彩空间类型
  if (image.cols != layout.reference_size[0] || image.rows != layout.reference_size[1] ||
      image.type() != CV_8UC3) {
    return std::unexpected(core::error("error.vision.capture_size_mismatch"));
  }
  Page page;
  page.image = image;
  page.bottom = bottom;
  // 首屏没有滚动条时，按整个分类已在一屏内展示处理。
  page.single_page = first_page && !bottom.at_bottom && !scrollbar_visible(image);
  // 单屏布局与带滚动条布局的列坐标略有差异，在此切换对应列位置表
  const auto& columns = page.single_page ? layout.columns_without_scrollbar : layout.columns;
  // 转换为灰度图供外壳检测与模板匹配使用
  cv::cvtColor(image, page.gray, cv::COLOR_BGR2GRAY);
  int readable_top = first_page ? layout.safe_y[0] : layout.scrolled_safe_top;
  int readable_bottom =
      (bottom.at_bottom || page.single_page) ? layout.bottom_safe_y : layout.safe_y[1];
  int row_step = layout.row_step;
  int card_height = layout.card_size[1];
  // 计算当前滚动相位对齐的首行 Y 坐标
  phase = (phase % row_step + row_step) % row_step;
  page.phase = phase;
  int first_row_y =
      phase +
      static_cast<int>(std::ceil(static_cast<double>(readable_top - phase) / row_step)) * row_step;
  bool empty_tail = false;
  // 按行高步进遍历安全视野内的所有完整行
  for (int y = first_row_y; y + card_height <= readable_bottom; y += row_step) {
    Row row{.y = y};
    // 逐列读取卡片
    for (int column = 0; column < static_cast<int>(columns.size()); ++column) {
      int x = columns[column];
      // 所有卡片（含问号卡）均具备统一外框；先用左/上外缘区分真实卡片与末尾空白槽。
      bool left_edge = shell_edge_present(page.gray, x, y, shell_left_outer, shell_left_inner);
      bool top_edge = shell_edge_present(page.gray, x, y, shell_top_outer, shell_top_inner);
      if (left_edge != top_edge) {
        return std::unexpected(core::error("error.vision.card_not_ready", y, column + 1));
      }
      if (!left_edge) {
        if (!bottom.at_bottom && !page.single_page) {
          return std::unexpected(core::error("error.vision.card_missing", y, column + 1));
        }
        empty_tail = true;
        continue;
      }
      if (empty_tail) {
        return std::unexpected(core::error("error.vision.gap_in_grid"));
      }

      Sample sample;
      sample.column = column + 1;
      // 提取文字区域灰度图用于接续追踪（不作 OCR）
      sample.name = page.gray(rect(shifted(layout.name_tracking_rect, x, y)));

      auto corner = page.gray(rect(shifted(corner_search_rect, x, y)));
      double owned_distance = match_distance(corner, templates.owned_corner);
      double unowned_distance = match_distance(corner, templates.unowned_corner);
      bool is_owned = owned_distance <= corner_max_distance &&
                      unowned_distance - owned_distance >= corner_min_margin;
      bool is_unowned = unowned_distance <= corner_max_distance &&
                        owned_distance - unowned_distance >= corner_min_margin;
      if (is_owned || is_unowned) {
        cv::Scalar mean;
        cv::Scalar deviation;
        // 校验卡片文字区域是否有对比度（确保不是空白未加载纹理）
        cv::meanStdDev(sample.name, mean, deviation);
        if (deviation[0] < content_min_deviation) {
          return std::unexpected(core::error("error.vision.content_not_ready", y, column + 1));
        }
        sample.owned = is_owned ? 1 : 0;
      } else {
        auto question = page.gray(rect(shifted(hidden_search_rect, x, y)));
        cv::Mat response;
        cv::matchTemplate(question, templates.hidden_question, response, cv::TM_CCOEFF_NORMED);
        double score{};
        cv::minMaxLoc(response, nullptr, &score);
        if (!std::isfinite(score) || score < hidden_min_score) {
          return std::unexpected(
              core::error("error.vision.ownership_not_ready", y, column + 1,
                          std::format("{:.4f}/{:.4f}", owned_distance, unowned_distance)));
        }
        // 问号卡片确定未拥有，值记为 0，且后续翻页锚点不采集其空白名称区。
        sample.hidden = true;
        sample.owned = 0;
      }
      row.cards.push_back(std::move(sample));
    }
    if (!row.cards.empty()) {
      page.rows.push_back(std::move(row));
    }
  }
  // 安全区内没有任何可读行则报错
  if (page.rows.empty()) {
    return std::unexpected(core::error("error.vision.no_readable_rows"));
  }
  return page;
}

// 从页面尾部提取文字模板作为下一页对齐锚点：选取重叠行 → 克隆普通卡文字灰度图
auto make_anchor(const Page& page, const Layout& layout, int overlap_rows)
    -> std::expected<Anchor, core::Error> {
  // 检查是否有足够的重叠行
  if (overlap_rows < 2 || static_cast<int>(page.rows.size()) < overlap_rows) {
    return std::unexpected(core::error("error.vision.not_enough_anchor_rows"));
  }
  Anchor anchor;
  int start = static_cast<int>(page.rows.size()) - overlap_rows;
  anchor.y = page.rows[start].y;
  anchor.span_rows = std::min(max_anchor_rows, overlap_rows);
  // 遍历重叠行收集锚点文字样本
  for (int i = start; i < start + anchor.span_rows; ++i) {
    if (page.rows[i].cards.size() != layout.columns.size()) {
      return std::unexpected(core::error("error.vision.gap_in_anchor_row"));
    }
    for (const auto& card : page.rows[i].cards) {
      // 问号卡占位保留，但空白文字不参与接续。
      if (!card.hidden) {
        anchor.templates.push_back({i - start, card.column - 1, card.name.clone()});
      }
    }
  }
  // 确保重叠区域内至少存在有效文字卡片
  if (anchor.templates.empty()) {
    return std::unexpected(core::error("error.vision.no_anchors"));
  }
  return anchor;
}

// 模板匹配计算页面滚动位移：多采样文字模板匹配 → 联合响应峰定位整体像素位移 → 局部容差微调
auto locate_anchor(const cv::Mat& image, const Anchor& anchor, const Layout& layout, bool at_bottom)
    -> AnchorMatch {
  cv::Mat gray;
  cv::cvtColor(image, gray, cv::COLOR_BGR2GRAY);
  int top = layout.scrolled_safe_top;
  int bottom = at_bottom ? layout.bottom_safe_y : layout.safe_y[1];
  int last = bottom - layout.card_size[1] - (anchor.span_rows - 1) * layout.row_step;
  if (last < top) {
    return {};
  }
  cv::Mat raw_scores;
  // 对所有锚点文字样本在对应列的纵向采样带内执行模板匹配
  for (const auto& sample : anchor.templates) {
    const auto& name = sample.pixels;
    int left = layout.columns[sample.column] + layout.name_tracking_rect[0];
    int offset = layout.name_tracking_rect[1] + sample.row * layout.row_step;
    cv::Mat response;
    cv::matchTemplate(gray(cv::Rect(left, 0, name.cols, gray.rows)), name, response,
                      cv::TM_CCOEFF_NORMED);
    for (int y = 0; y < response.rows; ++y) {
      if (!std::isfinite(response.at<float>(y, 0))) {
        response.at<float>(y, 0) = -1;
      }
    }
    cv::Mat row_scores = response.rowRange(top + offset, last + offset + 1).t();
    raw_scores.push_back(row_scores);
  }
  // 整体位置始终取严格对齐的联合峰值，局部容差不改变位移或页面行相位。
  cv::Mat raw_average;
  cv::reduce(raw_scores, raw_average, 0, cv::REDUCE_AVG, CV_32F);
  cv::Point best;
  cv::minMaxLoc(raw_average, nullptr, nullptr, nullptr, &best);

  // 每张名称仅在共同位置附近校正±1px；复用响应，不重做模板匹配或越过搜索边界。
  cv::Mat scores = raw_scores.clone();
  for (int row = 0; row < scores.rows; ++row) {
    const float* raw = raw_scores.ptr<float>(row);
    float* aligned = scores.ptr<float>(row);
    for (int i = 0; i < scores.cols; ++i) {
      if (i > 0) {
        aligned[i] = std::max(aligned[i], raw[i - 1]);
      }
      if (i + 1 < scores.cols) {
        aligned[i] = std::max(aligned[i], raw[i + 1]);
      }
    }
  }
  cv::Mat average;
  cv::reduce(scores, average, 0, cv::REDUCE_AVG, CV_32F);
  double score = average.at<float>(0, best.x);
  double weakest{};
  cv::minMaxLoc(scores.col(best.x), &weakest, nullptr);
  double runner_up_score = -1;
  // 寻找远离最佳峰值处的次优峰，计算峰值尖锐度差
  for (int i = 0; i < average.cols; ++i) {
    if (std::abs(i - best.x) > layout.row_step / 2) {
      runner_up_score = std::max(runner_up_score, static_cast<double>(average.at<float>(0, i)));
    }
  }
  int y = top + best.x;
  // 校验峰值分数是否达到高置信度要求
  return {
      .valid = score >= anchor_min_score && weakest >= anchor_min_sample_score &&
               score - runner_up_score >= anchor_min_margin,
      .displacement = anchor.y - y,
  };
}

}  // namespace features::scan::pages
