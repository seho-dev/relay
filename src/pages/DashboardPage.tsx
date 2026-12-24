import { Text, View } from "nsh";
import { navigateTo } from "../store/app";
import { isLoading, refreshAll } from "../store/connection";
import { Button, Icon, PageHeader } from "../ui";

export function DashboardPage(props: {
  sidebarCollapsed: boolean;
  onExpandSidebar: () => void;
}) {
  return (
    <View class="flex-1 min-h-0 bg-background">
      <PageHeader
        title="Dashboard"
        sidebarCollapsed={props.sidebarCollapsed}
        onExpandSidebar={props.onExpandSidebar}
        actions={
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label="Refresh"
            disabled={isLoading()}
            onPress={() => void refreshAll()}
          />
        }
      />

      <View class="flex-1 items-center justify-center p-8">
        <View class="w-full max-w-md items-center gap-5 rounded-xl border border-border bg-card p-8">
          <View class="size-12 items-center justify-center rounded-xl border border-border bg-muted/60">
            <Icon name="layout-dashboard" size={22} color="muted-foreground" />
          </View>
          <View class="items-center gap-1.5">
            <Text class="text-base font-semibold text-card-foreground">
              Dashboard — TODO
            </Text>
            <Text class="text-sm text-muted-foreground text-center">
              Overview widgets and activity summaries are not implemented yet. Jump directly to a workspace below.
            </Text>
          </View>
          <View class="w-full flex-row flex-wrap items-center justify-center gap-2 pt-1">
            <Button
              variant="outline"
              size="sm"
              label="Open Workflows"
              onPress={() => navigateTo("workflows")}
            />
            <Button
              variant="outline"
              size="sm"
              label="Open Runs"
              onPress={() => navigateTo("runs")}
            />
            <Button
              variant="outline"
              size="sm"
              label="Open Instances"
              onPress={() => navigateTo("instances")}
            />
            <Button
              variant="outline"
              size="sm"
              label="Open Plugins"
              onPress={() => navigateTo("plugins")}
            />
          </View>
        </View>
      </View>
    </View>
  );
}
